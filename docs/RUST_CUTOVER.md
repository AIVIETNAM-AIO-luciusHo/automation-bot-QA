# Kiểm tra trước khi chuyển sang Rust

**Chưa chuyển mặc định.** Python vẫn là chuẩn đối chiếu. Xem [hướng dẫn Rust](RUST_USAGE.md) trước khi chạy thử.

- [ ] CI Python và Rust đều xanh trên cùng commit. Chạy workflow build Linux, tải artifact và đối chiếu SHA-256 của binary với log.
- [ ] Trên sandbox, chạy `issues plan` bằng Python và Rust với cùng repo, trạng thái GitHub, đường dẫn nguồn, Markdown và danh bạ. Dùng hai thư mục kết quả riêng. So sánh `plan_sha256` trong hai file `plan.json`. Nếu lệch, đối chiếu từng mục với [hợp đồng](RUST_CONTRACT.md) và dừng chuyển đổi cho đến khi giải thích được sai khác.
- [ ] Owner chạy E2E thật bằng binary Rust trên repo QA. Chạy validate, plan, đọc PREVIEW, duyệt hash rồi apply. Kiểm tra nội dung, người nhận, nhãn, marker và backlink trên GitHub. Lập lại plan và xác nhận các task vừa tạo chuyển thành `SKIP`, không tạo trùng.
- [ ] Owner ghi nhận commit, kết quả so sánh và bằng chứng E2E, rồi nghiệm thu trước khi đổi mặc định.
- [ ] Giữ Python làm chuẩn đối chiếu, chỉ sửa lỗi và duy trì khả năng quay lại khi cần.
