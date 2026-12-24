# Hợp đồng R0 cho bản Rust

Bản đối chiếu dùng mã Python ở commit `2b8a568`. Hai tệp `golden/cases.json` và
`golden/expected.json` lưu 76 ca theo cùng thứ tự. Tên ca, Markdown, YAML và
issue giả nằm trong đầu vào. Fixture được rút từ `tests/fixtures/realcheck/tasks.md`,
các test parser/resolver/planner và backlog §7 đã trích trong
`docs/IMPLEMENTATION_TASKS.md`. Mỗi ca dùng repo `owner/repo`. Trường tùy chọn `source_file` đặt đường dẫn
nguồn tương đối, mặc định là `tasks.md`. Issue giả có `number`, `body`, tùy chọn `state` (mặc định
`open`) và `pull_request` như trong API. Fake cung cấp các login
`example-dev-1` đến `example-dev-3` và nhãn `backend`, `auth`, `database`.
Các trường tùy chọn `repo_status` và `repo_body` mô phỏng mã HTTP và JSON
của endpoint đọc repository. Issue giả được phân trang tối đa 100 hàng mỗi trang.

Đầu ra giữ task đã parse theo thứ tự dòng, diagnostics theo từng giai đoạn
(`code`, `line`, `level`, `task_id`), nội dung `plan.json` và
`PREVIEW.md`. Dòng đánh số từ 1, lỗi không có vị trí dùng `null`.
Khi Markdown có lỗi hoặc danh bạ không hợp lệ, ca có `status: BLOCK`,
`plan: null` và `preview_md: null`. Snapshot vẫn giữ tập task parser nhận
ra để đối chiếu. `MEMBERS_ERROR` là mã cấp ca do bộ sinh gán cho lỗi nạp
danh bạ. Python CLI báo lỗi danh bạ bằng văn bản. Nhãn không tồn tại tạo
`LABEL_MISSING` và chặn riêng task.

## Schema `plan.json`

Tất cả trường sau hiện diện trong JSON được Python sinh. Các chuỗi là UTF-8.
`PREVIEW.json` có cùng nội dung với `plan.json`.

| Trường | Kiểu và giá trị |
| --- | --- |
| `schema_version` | Chuỗi `"plan-v1"` |
| `repo` | Chuỗi `OWNER/REPO` |
| `source_file` | Đường dẫn Markdown tương đối với workspace, dùng dấu `/` |
| `items` | Mảng item, theo thứ tự task xuất hiện |
| `plan_sha256` | Chuỗi 64 chữ số hex thường |

| Trường của item | Kiểu và giá trị |
| --- | --- |
| `task_id` | Chuỗi ID của task |
| `action` | `CREATE`, `SKIP`, `BLOCK`. Python dành `UPDATE` cho M4, bản này có số lượng `UPDATE` bằng 0 |
| `title` | Chuỗi sau vô hiệu hóa và bỏ khoảng trắng hai đầu |
| `body` | Markdown hoàn chỉnh có LF cuối cho `CREATE` và `SKIP`, chuỗi rỗng cho `BLOCK` |
| `assignees`, `labels` | Mảng chuỗi, rỗng cho `BLOCK` |
| `issue_number` | Số nguyên của issue khớp marker khi `SKIP`, còn lại là `null` |
| `reasons` | Mảng chuỗi theo thứ tự phát sinh, rỗng cho `CREATE` |

## Marker và idempotency

```text
<!-- github-automation-bot: source=<source>; task_id=<ID>; schema=v1 -->
```

`source` là đường dẫn tương đối được percent-encode trên byte UTF-8, hex
viết hoa. Giữ nguyên ký tự ASCII chữ/số và `/._-~`. Marker ghi nguyên ID,
khi tìm khớp thì viết hoa ID và so chuỗi nguồn đã encode nguyên dạng.
Xét cả issue mở và đóng. Client Python bỏ qua hàng có `pull_request` là
dict không rỗng. Giá trị vắng mặt, `null` và dict rỗng được xử lý như issue.

Sau khi các bước kiểm tra qua, không thấy marker thì `CREATE`. Một marker
duy nhất trên dòng cuối của body hiện có sau khi bỏ khoảng trắng cuối
body, với cả dòng sau trim khớp mẫu, cho `SKIP`. Marker chỉ nằm ở vị trí
khác cho `FOREIGN_MARKER`. Từ hai lần xuất hiện trở lên cho
`DUPLICATE_MARKER`, kể cả lặp trên cùng issue. Hai trường hợp đó đều
`BLOCK`. Các lỗi xác thực được ưu tiên trước kết quả dò marker.

## Hash và chuẩn hóa

1. Bỏ duy nhất trường `plan_sha256` ở cấp plan. Giữ mọi trường còn lại,
   kể cả `null`, chuỗi rỗng và mảng rỗng.
2. Sắp xếp khóa object theo thứ tự từ điển mã điểm Unicode tại mọi cấp.
   Cấp plan có thứ tự `items`, `repo`, `schema_version`, `source_file`.
   Cấp item có thứ tự `action`, `assignees`, `body`, `issue_number`,
   `labels`, `reasons`, `task_id`, `title`. Giữ nguyên thứ tự mảng.
3. Ghi JSON compact với dấu phân cách `,` và `:`, không khoảng trắng
   định dạng, không LF cuối. Dùng quy tắc escape của Python
   `json.dumps(ensure_ascii=False)`. Giữ Unicode trực tiếp, không escape
   dấu `/`, escape dấu nháy kép, backslash và ký tự điều khiển JSON bắt
   buộc. Băm byte UTF-8 bằng SHA-256 rồi ghi hex thường.
4. Artifact JSON định dạng để đọc dùng khóa đã sắp xếp, thụt hai dấu cách
   và LF cuối. Hash lấy JSON compact ở trên.

Loader dùng UTF-8 nghiêm ngặt, bỏ BOM đầu tệp và chuyển CRLF hoặc CR
thành LF. Parser đánh số bằng `str.splitlines()`, nhận cả các ngắt dòng
Unicode mà Python hỗ trợ, và dựng nội dung nhiều dòng bằng LF. Tên trường,
tiêu đề cột và giá trị ưu tiên dùng casefold Unicode, đổi `đ` thành `d`,
NFD, bỏ ký tự có combining class khác 0 và gộp khoảng trắng. Tra tên/alias
trong danh bạ dùng NFC, sau đó casefold và gộp khoảng trắng, giữ dấu.
Giá trị task giữ dạng Unicode parser nhận được. Hash chưa có bước NFC
hay NFD riêng. Phần số của ID trong heading `TASK-<số>` nhận chữ số
thập phân Unicode (nhóm `Nd` như `\d` của Python) và giữ nguyên dạng
chữ số trong ID.

## Vô hiệu hóa nội dung do người dùng nhập

Python áp dụng cho tiêu đề, mô tả, từng tiêu chí nghiệm thu, Epic và từng
phụ thuộc. Đổi thành dấu cách các mã U+0000–0008, U+000B–001F,
U+007F–009F, U+200B–200F, U+202A–202E, U+2066–2069, rồi đổi `<` thành
`&lt;`. Tiếp theo, theo thứ tự, bọc backtick quanh `@` trước chữ/số
ASCII, `#` trước chữ số ASCII, cả cụm `://`, và dấu `!` ngay trước
`[`. Mục phân công do bot tạo dùng `@login` từ danh bạ đã phân giải.

## Sai khác có chủ ý của Rust

| Nợ và ca đối chiếu | Hành vi đích |
| --- | --- |
| M1.6, `comment-open-in-prose-debt`. Python coi dấu mở nằm giữa văn xuôi là comment không đóng và nuốt heading tiếp theo. | **Rust: hành vi mong muốn** — chỉ mở comment kéo dài khi `<!--` là token đầu tiên ngoài khoảng trắng trên dòng và nằm ngoài code. Giữ văn xuôi có dấu mở chưa đóng trên cùng dòng và giữ task kế tiếp. |
| M1.6, `tilde-separated-heading-debt` và `misspelled-heading`. Python bỏ qua `TASK ~ 002` và hiện đã cảnh báo với `TASKS-002`. | **Rust: hành vi mong muốn** — báo lỗi có số dòng cho heading task dùng dấu phân cách sai như `TASK ~ 002`, đồng thời giữ cảnh báo cho `TASKS-002`. |
| M1.6, `fence-four-space-indent-debt`. Python nhận fence thụt bốn dấu cách là fence mở. | **Rust: hành vi mong muốn** — ở cấp tài liệu, xem dòng thụt bốn dấu cách là code thụt lề. Heading hợp lệ bên dưới vẫn được parse. |
| M1.6, `comment-multiline-table` và `comment-field`. Hai ca nợ cũ hiện đã có `COMMENTED_TASK`. Với `comment-unclosed`, Python đặt cảnh báo tại dòng heading bị ẩn. | **Rust: hành vi mong muốn** — giữ một cảnh báo tại dòng mở cho mỗi comment thật chứa heading, bảng hoặc trường task, kể cả comment chưa đóng. Comment chưa đóng có thêm `UNCLOSED_COMMENT` tại dòng mở. Bỏ qua dữ liệu nằm trong comment. |
| Ranh giới comment/code, `comment-open-in-inline-code-debt`, `comment-closed-in-inline-code-debt` và `table-multibacktick-span-debt`. Python bỏ literal comment hoặc báo lỗi oan, và tách nhầm pipe trong code span nhiều backtick. | **Rust: hành vi mong muốn** — nhận diện đúng delimiter code span theo độ dài, giữ nguyên literal (kể cả `<br>`) và pipe trong span, nhận diện comment và fence theo ngữ cảnh bằng cùng bộ quét. Nhận fence ở đầu phần nhìn thấy của dòng sau khi comment đóng. |
| `neutralize-existing-code-span-debt` | **Rust: hành vi mong muốn** — giữ nguyên span có sẵn. Python chèn backtick vào nội dung code. |

Các ca mang hậu tố `-debt` lưu hành vi Python thực tế. Test Rust cho các
sai khác có chủ ý cần kiểm tra hành vi đích trong bảng.

## Vô hiệu hóa trong Rust

R4 dùng mặt nạ byte R2b trên từng trường Markdown gốc, trước khi thay ký tự
điều khiển, escape HTML hoặc bọc tham chiếu. Giữ nguyên từng byte trong code
span, fence và code thụt lề, kể cả delimiter, dấu `<`, bidi và comment.
Tiêu đề bỏ khoảng trắng hai đầu trước khi phân vùng. Khi dò issue, bỏ qua
ví dụ marker trong code để chúng không làm trùng marker thật cuối body. Dòng cuối
vẫn được xét sau trim, kể cả khi thụt lề.

Ngoài code, dùng quy tắc Python ở trên. Giữ nguyên GH-N và SHA trong R4.
Một span đóng đúng không ảnh hưởng dấu bọc ở đoạn văn kế bên. Ví dụ
``x x `plain` @foo)`` thành ``x x `plain` `@`foo)``. Nếu dấu bọc chạm
backtick hoặc trường có backtick ngoài vùng code, dùng thực thể HTML
`&commat;`, `&num;`, `&colon;//`, `&excl;` để tránh ghép delimiter.
Bỏ một backslash escape trước ký hiệu nếu số backslash liên tiếp là lẻ.
Không bọc lại chuỗi ``` `://` ``` trong đích liên kết. Áp dụng lại cho cùng
trường phải cho cùng byte. Phân công do bot tạo giữ nguyên.

Ví dụ ``mục `#`1`` và ``https`://`github.com/owner/repo/issues/1`` tách
cú pháp tự liên kết. Kiểm tra offline chỉ xác nhận Markdown và byte đầu ra.
Cần kiểm tra backlink thật trên GitHub QA.

### Allowlist R4

Golden có 53/56 hash khớp. **Rust: hành vi mong muốn** ở ba ca đã giải thích
trong bảng trên gồm `tilde-separated-heading-debt` (chặn trước plan),
`comment-closed-in-inline-code-debt` và `neutralize-existing-code-span-debt`
(giữ nguyên code). Ca `neutralize-gh-number-and-sha-debt` khớp Python.

Bộ độc lập 437 ca (seed 440735) có 288 ca khớp toàn bộ plan và diagnostics.
Danh sách dưới đây ghi từng ca lệch theo tiền tố và hậu tố số của tên ca.
Một ca có thể có nhiều lý do. Hồi quy R2b được theo dõi riêng.

- **Rust: hành vi mong muốn** — Nhận ID chứa chữ số Unicode Nd theo đúng dạng gốc. Python bỏ sót marker nên có thể tạo issue trùng. `ordinary-` (3, 6, 11, 13, 24, 26, 34, 38, 46, 47, 50, 51, 62, 76, 80, 92, 106, 111, 151, 166, 176, 190, 191, 192, 193, 199, 223, 228, 236, 246, 251, 258, 274, 279, 281, 291, 300, 306, 320, 324, 339, 340, 341, 352, 377, 417). `debt-` (12, 27, 164, 277, 351, 359, 367). `code-` (25, 33, 48, 54, 71, 74, 88, 103, 113, 114, 122, 125, 130, 131, 136, 138, 145, 155, 163, 186, 194, 201, 202, 204, 212, 214, 237, 260, 272, 284, 292, 295, 299, 332, 333, 335, 347, 394, 412, 418).
- **Rust: hành vi mong muốn** — Giữ comment và marker literal trong code. `code-` (4, 54, 72, 82, 163, 216, 220, 249, 331, 344). `spoof`
- **Rust: hành vi mong muốn** — Giữ mention, URL và tham chiếu trong span. `code-` (57, 65, 123, 208, 260, 289, 325, 330, 347, 396).
- **Rust: hành vi mong muốn** — Giữ nguyên span nhiều backtick. `code-` (194, 218, 299, 374, 415).
- **Rust: hành vi mong muốn** — Tránh ghép dấu bọc với backtick chưa đóng. `code-` (8, 15, 48, 69, 118, 130, 132, 157, 162, 183, 221, 229, 234, 256, 261, 268, 292, 311, 318, 361, 388, 393, 395, 400, 402, 405).
- **Rust: hành vi mong muốn** — Tránh ghép hai backtick khi mention sát span. `code-` (52, 99, 142, 153, 181, 211, 212, 219).
- **Rust: hành vi mong muốn** — Bỏ escape để backtick mở có hiệu lực. `code-` (88, 138, 150, 174, 345, 389).
- **Rust: hành vi mong muốn** — Chặn số issue bằng 0. `invalid-number`
- Lỗi Rust R2b đã biết về comment trước code thụt lề, chưa sửa. `comment-indent`

## Số đo cơ sở

```sh
UV_OFFLINE=1 UV_NO_SYNC=1 uv run python tools/bench_python.py
```

Máy Intel Core i5-12450HX (12 CPU logic), x86_64, Linux
6.6.87.2-microsoft-standard-WSL2, glibc 2.39, CPython 3.13.18.
Mỗi cỡ dùng một lượt làm nóng và bảy lượt đo, tính từ khi gọi CLI
`issues plan` đến khi CLI trả về. Phép đo gồm đọc fixture, parse, phân
giải, GitHub giả trong bộ nhớ, dựng hash và ghi ba artifact vào thư mục
tạm. Thời gian tạo fixture và kiểm tra artifact nằm ngoài khoảng đo.

| Task | Trung vị (ms) | Min (ms) | Max (ms) |
| ---: | ---: | ---: | ---: |
| 10 | 11.796 | 7.539 | 16.021 |
| 100 | 25.432 | 23.828 | 28.922 |
| 1000 | 153.862 | 76.342 | 188.631 |

Để sinh lại snapshot, chạy
`UV_OFFLINE=1 UV_NO_SYNC=1 uv run python tools/make_golden.py`.
Test pytest sinh vào thư mục tạm và so byte với `golden/expected.json`.

## Bộ quét vùng Markdown trong Rust

Rust dùng khoảng byte từ `pulldown-cmark` 0.13 để phân vùng code span, code
thụt lề, code fence và HTML. Bộ quét giữ quy tắc comment riêng của bot,
đánh dấu comment trên nguồn và phân tích lại phần Markdown lộ ra khi bỏ
comment. Cách này giữ số dòng gốc và áp dụng đúng ngữ cảnh cho heading hoặc
fence xuất hiện sau dấu đóng, kể cả khi còn bốn dấu cách thụt lề.

Parser heading, bảng và trường dùng cùng mặt nạ vùng. Bảng dùng cú pháp phân
cột của bot. Pipe trong code span là nội dung ô, kể cả với delimiter nhiều
backtick. Code block trong danh sách và blockquote cũng được che. Fence lồng
có thể kết thúc khi vùng chứa kết thúc trước phần văn bản tiếp theo.

Đối chiếu golden của lần thay bộ quét này có 68 ca khớp, 8 ca trong allowlist
hiện có và 0 ca mới vào allowlist.

### Hồi quy từ R2a
Tester độc lập (SHA `d55bdb1`) FAIL đúng một ca, Owner chọn merge và ghi nhận ở đây:
```markdown
<!-- ghi chú -->## TASK-1: Tiêu đề `
<!-- `
## TASK-2: Phải ẩn
```
Rust chỉ đọc `TASK-1`, phát `UNCLOSED_COMMENT` và `COMMENTED_TASK` tại
dòng 2. Test hồi quy cũng kiểm tra biến thể comment đóng cùng dòng
``<!-- - Owner: ` -->``, chỉ phát `COMMENTED_TASK` tại dòng 2.

## Lỗi đã biết của bộ quét Rust sau R2b (chưa sửa)
Tester độc lập (SHA `9422430`) FAIL hai ca cực hiếm; Owner chọn merge và ghi nhận (hành vi MONG MUỐN nêu bên dưới):
1. `<!-- note -->    <!--` rồi dòng trống và `## TASK-1: visible`: `<!--` sau 4 dấu cách nằm trong code thụt lề, chỉ đọc `TASK-1`, không cảnh báo. Hiện Rust báo `UNCLOSED_COMMENT` và `COMMENTED_TASK` ở dòng 1 và mất `TASK-1`.
2. `<!-- note -->` ngay trước một code span nhiều dòng chứa `<!-- - Owner: literal -->`: comment trong code span là literal, không có `COMMENTED_TASK`. Hiện Rust báo sai dòng 2 (Python cũng sai).
Cả hai cần comment đóng ngay trước cấu trúc code trên cùng dòng; nên thêm vào fuzz khi làm R4.

## Khác biệt có chủ ý của members.yaml trong Rust (chặt hơn Python, fail-closed)
Rust CHẶN (MEMBERS_ERROR) hai nhóm YAML hợp lệ mà Python chấp nhận, vì danh tính phải xác định không mơ hồ: tag tường minh (`!!str yes`, `!<tag:yaml.org,2002:str> dev-one`) và block scalar (`github: |-` hoặc `>`). Cách viết đúng: đặt login trong dấu nháy. Tester độc lập (SHA `b18085b`) xác nhận không có ca nào Rust gán nhầm người (54 ca định hướng và 5.000 mẫu ngẫu nhiên). Scalar thuần không phải chuỗi theo luật YAML 1.1 (`0b101`, `0xFF…`, `012`, `1_000`, `yes`, `~`, ngày) bị chặn ở cả hai bên.

## Lỗi đã biết của bộ vô hiệu hóa Rust sau R4 (chưa sửa)
Tester độc lập (SHA `7316987`) FAIL một ca cực hiếm; Owner chọn merge và ghi nhận: `neutralize()` không lũy đẳng khi U+200B đứng ngay trước ba dấu cách và một code span nhiều dòng (`"​   `a\n#1`"`: lần 1 ra `"    `a\n#1`"`, lần 2 đổi `#1` trong span). Nguyên nhân: zero-width bị đổi thành khoảng trắng nên lần quét sau thấy code thụt lề. Hành vi MONG MUỐN: chuẩn hóa ký tự điều khiển/zero-width TRƯỚC khi dựng mặt nạ vùng, để kết quả lũy đẳng. Chỉ ảnh hưởng khi áp dụng hai lần; planner chỉ áp dụng một lần. Ca tương tự: `"​~~~\n@a\n~~~\n@a\n~~~"`. Thêm vào fuzz ở giai đoạn sau.

## Giới hạn đã biết của phát hiện marker khi apply (R6, chung Python và Rust)
Marker bot có khoảng trắng/tab thừa BÊN TRONG (ví dụ hai dấu cách trước `task_id=`) không được cả Python lẫn Rust nhận ra, nên một issue có marker bị sửa tay như vậy sẽ không chặn việc tạo task cùng khóa. Bot không tự sinh marker dạng này; nguy cơ chỉ khi người dùng sửa tay marker. Hành vi MONG MUỐN (chưa làm): chuẩn hóa mọi dạng khoảng trắng trong marker trước khi phân tích. Tester độc lập (SHA `6a7eb33`): 0 ca Python chặn mà Rust cho tạo trên 122 ca; Rust chặt hơn Python ở 27 ca (casefold toàn bộ body, NFC/NFD, source khác repo).

## Benchmark R7

`plan-v1` gắn với một repo. `issues validate` và `issues plan` nhận
`--concurrency` từ 1 đến 32, mặc định 8. Sau khi kiểm tra repo và quyền,
client kiểm tra từng login duy nhất (không phân biệt hoa thường) và danh
sách nhãn. Diagnostics theo thứ tự nguồn, assignee trước nhãn. Khi gặp lỗi
nghiêm trọng, bộ chạy ngừng cấp việc, hủy các GET đứng sau lỗi và đợi các
GET đứng trước để chọn lỗi đầu tiên theo nguồn. Plan chỉ đọc issues khi
không có lỗi toàn cục. Apply vẫn đọc và ghi tuần tự.

Mỗi client dùng chung ngân sách 2.048 GET, kể cả phân trang và thử lại.
Với 429 hoặc 403 do giới hạn, mọi GET mới cùng chờ đến hạn muộn nhất.
Giữ chính sách thử lại tối đa hai lần nếu thời gian chờ từ 0 đến 2 giây,
tối thiểu lần lượt 100 và 200 ms. Nếu không xác định được hạn, hạn dài
hơn hoặc đã hết lượt thử, client chặn các GET từ vị trí lỗi trở đi và
các lượt đọc mới. Chỉ các GET đứng trước lỗi trong cùng đợt được tiếp tục
để chọn diagnostic đầu tiên theo nguồn.

Đo trên Linux x86_64, Intel Core i5-12450HX, rustc 1.100.1
(20ddd0171), profile test, CPython 3.13.18. Chạy từ thư mục gốc.

```sh
(cd rust && cargo test -p github-bot-github benchmark_r7 -- --ignored --nocapture)
uv run python tools/bench_python.py --reads
```

Mỗi ô là một lần đo bằng ms từ lúc bắt đầu validate GitHub đến khi đọc
xong issues. Máy chủ giả trong tiến trình chờ 20 ms mỗi GET. Sandbox
chặn socket loopback. Python dùng HTTPX MockTransport, Rust trả phản hồi
giả trước lớp HTTP. Không tính parse, resolve, tạo client, dựng plan hay
ghi file. Mỗi ca có số GET bằng số login cộng 3 (repo, nhãn, issues).
Với 10 task và 20 login, mỗi task có hai người. Số đo có thể dao động
theo tải máy và chỉ phản ánh bước đọc giả lập.

| Task | Login | Python tuần tự | Rust 1 | Rust 8 | Rust 32 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | 1 | 83.4 | 85.7 | 64.2 | 107.8 |
| 10 | 5 | 164.5 | 170.5 | 64.3 | 64.3 |
| 10 | 20 | 478.2 | 492.4 | 106.4 | 81.8 |
| 100 | 1 | 83.2 | 85.9 | 64.5 | 64.3 |
| 100 | 5 | 163.8 | 171.8 | 64.3 | 64.7 |
| 100 | 20 | 473.0 | 491.3 | 107.3 | 64.5 |
| 1000 | 1 | 85.5 | 86.6 | 65.5 | 69.4 |
| 1000 | 5 | 166.4 | 175.8 | 70.5 | 65.2 |
| 1000 | 20 | 472.3 | 497.6 | 112.0 | 71.6 |

## M4a: `issues sync` chỉ đọc (Rust)

```sh
github-bot issues sync --input tasks.md --members members.yaml --repo OWNER/REPO --output-dir out
```

Cần `GITHUB_TOKEN`. Chỉ GET (`/issues?state=all`, phân trang như `plan`); không đóng, xóa, mở lại,
sửa hay comment, không có cờ ghi. Ghi hai tệp vào `output-dir` (cùng quy tắc an toàn như `plan`:
trong workspace, từ chối symlink): `SYNC_REPORT.md` và `sync_report.json`
(`schema_version: "sync-v1"`, không có hash vì không có bước duyệt). Thư mục đầu ra được kiểm
(ngoài workspace, symlink, tệp đích là symlink) TRƯỚC khi đọc GitHub và không tạo gì khi kiểm.
Mọi chuỗi lấy từ GitHub hoặc Markdown (tiêu đề mục, login, nhãn…) được thoát ký tự điều khiển,
bidi và zero-width thành `\u{XXXX}` trước khi vào `differences`/`notes`.

Khóa tìm issue giống `plan`: marker dòng cuối, cùng nguồn, ID không phân biệt hoa/thường, bỏ PR.
Giá trị mong đợi lấy từ chính bộ dựng plan (title, body, assignees, labels) với repo trống.

| Trạng thái | Điều kiện |
| --- | --- |
| `UNCHANGED` | Đúng một issue có marker cuối và mọi mục dưới đây khớp |
| `DRIFT` | Có issue nhưng khác. `differences` liệt kê: `title`; `assignees: thiếu […] thừa […]` (login không phân biệt hoa/thường); `labels: thiếu […] thừa […]` (casefold Unicode); `body: vùng '<tên>' khác` hoặc `body: thiếu vùng '<tên>'` |
| `CONFLICT` | Fail closed, không so sánh: marker trùng (kể cả cùng issue), marker nằm giữa body, marker khác nguồn, hoặc task không phân giải được (assignee lạ…). Lý do ở `notes` |
| `MISSING` | Task chưa có issue (dùng `plan` rồi `apply`). Ngoài bốn trạng thái ban đầu vì cần cho task mới |
| `ORPHAN` | Issue có marker cuối của nguồn này nhưng task không còn trong file. `task_id` là ID viết hoa; giữ nguyên issue |

Body so theo vùng `## Tiêu đề` sau khi chuẩn hóa CRLF và bỏ marker cuối, theo thứ tự xuất hiện của từng
tên vùng. Issue có nhiều hơn số lần mong đợi cùng một tên vùng là `DRIFT`
(`body: mục trùng tên '<tên>' (n lần, mong đợi m)`), không bị bỏ im lặng. Vùng không nằm trong body
dựng sẵn, và văn bản trước vùng đầu tiên, là nội dung của người dùng: ghi vào `notes`, không phải
khác biệt. Issue đã đóng vẫn được so sánh và có ghi chú "đã đóng".

Mã thoát: `0` khi mọi task `UNCHANGED` (không có `DRIFT`, `CONFLICT`, `MISSING`, `ORPHAN`: chạy lại
không phát sinh việc); `1` khi có bất kỳ trạng thái khác, hoặc khi Markdown có lỗi (như `plan`: in
chẩn đoán và không ghi artifact); `2` khi lỗi token, repo, tệp, danh bạ, thư mục đầu ra hoặc GitHub
(không đọc đủ danh sách issue, phản hồi sai).

Giới hạn đã biết: chưa lưu trạng thái cũ để phân biệt người dùng sửa tay với task đổi, nên mọi
khác biệt là `DRIFT` và chưa có `CONFLICT` kiểu "cùng vùng bị sửa"; assignee và nhãn của
người dùng thêm vào cũng hiện là `thừa`. M4b (ghi) cần quyết định cách lưu trạng thái trước khi cập
nhật. ID của `ORPHAN` được suy từ khóa casefold nên ID viết thường nguyên bản hiển thị bằng chữ hoa.
Chưa chạy thật trên GitHub; mọi test dùng GitHub giả.

## M4b: `issues sync-apply` ghi METADATA (Rust)

Bất biến ghi, thay cho "chỉ POST": **executor là module duy nhất được ghi GitHub, và chỉ có hai thao tác:
`POST /repos/{o}/{r}/issues` (tạo issue, `apply`) và `PATCH /repos/{o}/{r}/issues/{n}` với đúng ba
trường `title`, `assignees`, `labels` (`sync-apply`)**. Không PUT, không DELETE, không PATCH `body`,
`state` hay trường khác, không comment, không theo redirect, token chỉ từ `GITHUB_TOKEN`. Test tĩnh
`only_executor_can_write` đếm đúng một `.post(` và một `.patch(`, cả hai trong `executor.rs`.

```sh
github-bot issues sync --input tasks.md --members members.yaml --repo OWNER/REPO --output-dir out
github-bot issues sync-apply --plan out/sync_plan.json --repo OWNER/REPO --approve-hash <sync_sha256> --write
```

`sync` (M4a) ghi thêm `sync_plan.json` (`schema_version: "sync-plan-v1"`) và in `sync_sha256`.
Hash tính như `plan-v1`: bỏ trường `sync_sha256`, sắp xếp khóa mọi cấp, JSON gọn, SHA-256 hex thường;
gắn với repo, nguồn và trạng thái "trước" của từng issue. Mỗi mục:

| Trường | Ý nghĩa |
| --- | --- |
| `status` | Như báo cáo `sync` |
| `before` | Chỉ với `DRIFT`: title, state, assignees, labels lúc lập plan |
| `set_title` | Title mong đợi nếu khác |
| `add_assignees`, `add_labels` | Chỉ phần THIẾU. Phần người dùng thêm KHÔNG bị bỏ |
| `manual` | Việc cần xử lý tay, bot không ghi: body khác, assignee/nhãn thừa |
| `reasons` | Lý do `CONFLICT`/`ORPHAN` |

`sync-apply` theo thứ tự (mọi từ chối là exit 2, không gọi mạng ở các bước 1–3):
1. Thiếu `--write` ⇒ `WRITE_REQUIRED`.
2. Hash không phải 64 hex thường, tính lại không khớp, hoặc `sync_sha256` trong tệp khác ⇒ từ chối.
   Repo khác plan, plan là symlink/ngoài workspace, sai cấu trúc hoặc giá trị ⇒ từ chối.
3. Mục `CONFLICT` hoặc `ORPHAN` ở BẤT KỲ đâu ⇒ `PLAN_BLOCKED`, từ chối cả plan. `UNCHANGED` và
   `MISSING` không có việc ghi. `DRIFT` chỉ có `manual` (ví dụ chỉ khác body) cũng không ghi.
4. Không có mục nào cần ghi ⇒ thoát 0 mà không cần token hay mạng.
5. Đọc lại repo, quyền, assignee và nhãn bằng validator của `apply`: nhãn không tồn tại hoặc assignee
   không gán được ⇒ từ chối cả plan trước khi ghi (không để GitHub quyết định nhãn lạ; có thể GitHub tự tạo nhãn, chưa kiểm chứng).
6. Tuần tự từng mục có việc ghi: `GET /issues/{n}` rồi so với `before`. Bằng trạng thái "sau" ⇒
   `already_applied` (không PATCH). Khác `before` ⇒ `STALE`, dừng. Còn lại PATCH một lần, không
   retry, với `title` (nếu đổi) và tập assignees/labels = hợp của phần hiện có và phần thiếu (PATCH thay
   cả tập nên phải gửi hợp để không làm mất phần người dùng thêm). Đọc phản hồi và đối chiếu title,
   assignees, labels; lệch ⇒ `TITLE_MISMATCH`/`ASSIGNEE_MISMATCH`/`LABEL_MISMATCH`.
7. Lỗi một mục (HTTP, `STALE`, đối chiếu) dừng các mục sau (`not_attempted`), như `apply`.

Audit `audit-<8 ký tự sync_sha256>.jsonl` cạnh plan, tạo mới độc quyền (đã tồn tại ⇒ `AUDIT_OPEN`, chưa
ghi gì), mỗi mục một dòng, cùng khóa như `apply`, không chứa token, body hay phản hồi máy chủ.

Idempotent: chạy `sync` lại sau khi áp dụng cho plan mới không còn mục nào có việc ghi. Chạy lại CÙNG
plan luôn dừng ở `AUDIT_OPEN` (0 PATCH) vì audit của nó đã tồn tại; `already_applied` chỉ gặp khi audit cũ bị
chuyển đi. Cách dùng đúng là chạy `sync` lại để lấy plan mới. Hai bản sao của một plan đặt ở hai output-dir
khác nhau có hai audit riêng và có thể chạy song song: người vận hành không được làm vậy (trạng thái
`before` kiểm lại trước mỗi PATCH giảm nhưng không loại bỏ rủi ro ghi chồng).

Giới hạn đã biết: không bao giờ sửa body (chưa có trạng thái cũ để phân biệt người dùng sửa tay với task đổi),
không bỏ assignee/nhãn thừa, không đổi state; đua ghi giữa GET và PATCH vẫn còn một khoảng hở (GitHub không có
cập nhật có điều kiện); plan tối đa 50 mục và mỗi số issue chỉ xuất hiện một lần (trùng ⇒ `INVALID_PLAN`);
`before.title/assignees/labels` trong `sync_plan.json` là nguyên văn GitHub vì phải khớp lúc so sánh và băm,
nên có thể chứa ký tự bidi/zero-width hiển thị khi mở tệp bằng trình soạn thảo (mọi dòng `manual`/`reasons` và
mọi thông báo của CLI đã được thoát); chưa chạy thật trên GitHub.
