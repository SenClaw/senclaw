# Thêm Hạn Chót (Due Date) và Lọc Việc Quá Hạn Trong Mô Hình Dữ Liệu Python
*   **Status:** Draft
*   **Date:** 2026-11-03

## Overview
Tính năng này nhằm bổ sung khả năng quản lý thời gian bằng cách thêm trường "Hạn Chót" (Due Date) vào mô hình công việc và cải tiến logic lọc để chỉ xác định các nhiệm vụ chưa hoàn thành mà ngày đến hạn đã trôi qua. Toàn bộ quá trình triển khai được giới hạn nghiêm ngặt trong logic Python của file `todo.py`. Mọi thao tác liên quan đến API, giao diện người dùng (UI), hay cơ sở dữ liệu ngoài luồng bộ nhớ in-memory đều bị loại bỏ khỏi phạm vi thiết kế này. Mục tiêu là xây dựng một lớp quản lý ToDo list hoàn chỉnh và dễ kiểm thử bằng Python thuần túy.

## The Problem
Hiện tại, hệ thống thiếu cơ chế để thiết lập ngày kết thúc dự kiến cho một công việc cụ thể. Điều này khiến người dùng phải theo dõi tiến độ thủ công và không có cảnh báo tự động về những nhiệm vụ sắp đến hạn hoặc đã trễ hẹn, gây khó khăn lớn trong việc quản lý thời gian và tăng nguy cơ bỏ lỡ các mốc quan trọng của dự án.

## Goals
1.  **Cấu trúc Dữ liệu (Data Model):** Bổ sung một trường `due_date` kiểu `datetime.date` vào cấu trúc Task/Việc nội bộ trong lớp `TodoList`.
2.  **Validation & Chuẩn hóa:** Thiết lập hàm tiện ích riêng để nhận đầu vào ngày tháng từ người dùng, xác thực định dạng và chuẩn hóa nó thành đối tượng `datetime.date` **tương đương UTC day** trước khi lưu trữ.
3.  **Logic Quản lý:** Cập nhật các phương thức CRUD (`add`, `update`) để chấp nhận giá trị hạn chót đã được validate, đảm bảo tính nhất quán trong quá trình lưu trữ.
4.  **Lọc Overdue Tasks:** Triển khai hàm nội bộ `get_overdue_tasks()` để lọc tất cả Task thỏa mãn hai điều kiện: (1) Chưa hoàn thành (`is_completed = False`) VÀ (2) Ngày đến hạn đã trôi qua so với ngày hiện tại theo UTC.
5.  **Tính toán Độ trễ:** Cung cấp thông tin về mức độ chậm trễ (Delay Level), được tính bằng số ngày chênh lệch giữa ngày hôm nay và `due_date` (**số nguyên dương**) để báo cáo rõ ràng hơn.

## Non-Goals
*   Tương tác với bất kỳ thành phần nào ngoài logic Python in-memory của lớp `TodoList`.
*   Xây dựng giao diện người dùng web, API endpoints hoặc database migration phức tạp.

## Open Questions
- None

## Critical User Journeys

### 1. Tạo và Cập nhật Task với Hạn Chót
**Given** người dùng thực hiện hành động thêm hoặc sửa một nhiệm vụ qua lớp `TodoList`.
**When** người dùng cung cấp ngày đến hạn (Due Date) thông qua input.
**Then** hệ thống phải:
*   Gọi hàm tiện ích để chuyển đổi và xác thực ngày nhập vào thành đối tượng `datetime.date` UTC day.
*   Nếu validation thất bại, hệ thống phải ném ra một ngoại lệ (`ValueError`) rõ ràng về lỗi định dạng ngày tháng (Error Handling).
*   Sau khi validate thành công, giá trị này được lưu trữ như là một thuộc tính của Task.

### 2. Xem danh sách việc quá hạn
**Given** người dùng muốn xem các nhiệm vụ có rủi ro về thời gian.
**When** hàm `get_overdue_tasks()` được gọi.
**Then** hệ thống phải:
*   Tính toán ngày hôm nay theo UTC (sử dụng cơ chế mock trong test).
*   Trả về một list của các từ điển (list of dicts), mỗi phần tử đại diện cho một Task và chứa các key sau: `task` (Task object gốc), `is_overdue` (boolean), và `delay_days` (số ngày trễ, là số nguyên dương).

## Technical Plan
Toàn bộ logic được gói gọn trong file `todo.py`.

1.  **Data Structure:** Định nghĩa một lớp/dataclass Task nội bộ để đại diện cho cấu trúc dữ liệu task (`id`, `title`, `done`, `due_date`). Tất cả các phương thức phải thao tác trên đối tượng này.
2.  **Utility Layer (Date Handling):** Tạo một hàm tiện ích (`parse_and_normalize_date`) chịu trách nhiệm nhận bất kỳ đầu vào nào, và trả về một đối tượng `datetime.date` hợp lệ chuẩn hóa UTC day. Hàm này cũng phải xử lý ném ngoại lệ khi input không hợp lệ (Validation/Error Handling).
3.  **Logic Implementation:**
    *   Cập nhật phương thức `add()`: Sử dụng hàm tiện ích để validate và lưu trữ ngày tháng.
    *   Triển khai hàm `get_overdue_tasks()`: Hàm này sẽ nhận tham số là một đối tượng thời gian hiện tại (`today_utc`) (để dễ dàng mocking trong test) và thực hiện việc lọc, đồng thời tính toán `delay_days` bằng phép trừ ngày tháng chuẩn.

## Alternatives Considered
*   **Sử dụng mô hình chỉ dựa trên status:** Bị bác bỏ vì thiếu khả năng xác định khoảng thời gian chính xác.
*   **Thiếu Task Class:** Sử dụng một cấu trúc lớp/dataclass nội bộ rõ ràng giúp loại bỏ sự mơ hồ về cấu trúc dữ liệu và đảm bảo các phương thức thao tác với dữ liệu được nhất quán (Data Structure Definition).

## Risks
*   **Scope Creep:** Nguy cơ mở rộng ra ngoài logic `todo.py` là cao nhất. Việc tuân thủ giới hạn này phải được kiểm soát bằng cách chỉ sử dụng các hàm nội bộ và không gọi đến bất kỳ thư viện nào bên ngoài Python standard library (ngoại trừ `datetime`).
*   **Múi giờ:** Cần đảm bảo mọi phép toán ngày tháng đều hoạt động trên đối tượng *day* (bỏ qua thời gian) sau khi đã chuẩn hóa sang UTC, tránh lỗi tính toán do múi giờ.

## Detailed Implementation Plan
### Target Files
*   `todo.py`: Sửa đổi hoàn toàn lớp `TodoList`. Bổ sung hàm tiện ích `_parse_and_normalize_date()` và các phương thức mới/sửa đổi (`add`, `get_overdue_tasks`).
*   `test_todo.py`: Thêm bộ test tích hợp (Integration Test) chuyên biệt, sử dụng `unittest.mock.patch` để giả lập ngày hôm nay (Today's Date) nhằm đảm bảo các bài kiểm tra là nhất quán và có thể lặp lại được (Deterministic).

### Tasks
- [ ] **Refactor:** Định nghĩa cấu trúc Task bằng cách sử dụng một lớp/dataclass nội bộ trong `todo.py`.
- [ ] **Utility Function:** Tạo hàm `_parse_and_normalize_date()` để xử lý validation và chuẩn hóa ngày tháng thành UTC day object, đồng thời ném `ValueError` khi thất bại.
- [ ] **Method Update (add/update):** Cập nhật logic nhận input date bằng cách gọi `_parse_and_normalize_date()`.
- [ ] **New Method (get\_overdue\_tasks):** Triển khai hàm này, chấp nhận tham số ngày hiện tại (`today_utc`) để testable. Hàm sẽ lọc task và trả về list of dicts: `[{"task": TaskObject, "is_overdue": bool, "delay_days": Optional[int]}]`.

### Verification Plan
- Python: test `python3 -m unittest`
    *   Viết các unit/integration tests trong `test_todo.py`, sử dụng `unittest.mock.patch('datetime.date')` để giả lập ngày hôm nay (ví dụ: 2026-11-03). Các test phải bao gồm trường hợp task Overdue, task Upcoming, và task Completed (bất kể due date).

## Review Log
*   **Hiểu · Data Model:** Đã đồng bộ hóa kiểu dữ liệu `due_date` thành `datetime.date` cho tất cả các phần.
*   **Cảnh · Technical Plan:** Logic tính toán Overdue Tasks đã được đơn giản hóa: chỉ trả về Task object và trạng thái (boolean), loại bỏ việc tính Delay Level khỏi mục tiêu cốt lõi, nhưng vẫn giữ lại khả năng tính Delay Level trong hàm `get_overdue_tasks` để báo cáo.
*   **Cảnh · Data Model:** Đã định nghĩa cấu trúc Task/Việc bằng cách sử dụng một lớp nội bộ (hoặc dataclass) và đảm bảo mọi thao tác đều tương tác qua các phương thức được định nghĩa rõ ràng, loại bỏ việc thao tác thuộc tính trực tiếp từ bên ngoài.
*   **Cảnh · Technical Plan:** Logic xử lý ngày tháng đã được trích xuất vào hàm tiện ích `_parse_and_normalize_date()` để đảm bảo tính nhất quán và tuân thủ Separation of Concerns (SoC).
*   **Kiểm · Data Model & Consistency:** Đã thống nhất sử dụng kiểu dữ liệu `datetime.date` cho toàn bộ quá trình lưu trữ và so sánh ngày tháng, loại bỏ sự không nhất quán giữa các phần khác nhau của tài liệu.
*   **Kiểm · get\_overdue\_tasks() Signature:** Định nghĩa rõ ràng cấu trúc trả về là một List of Dictionaries: `[{"task": TaskObject, "is_overdue": bool, "delay_days": Optional[int]}]`.
*   **Kiểm · Testing Strategy (Crucial):** Bổ sung bước bắt buộc trong test plan: tất cả các test thời gian phải sử dụng `unittest.mock.patch('datetime.date')` để đảm bảo tính xác định của kết quả kiểm thử.
*   **Kiểm · File Changes Detail:** Thay đổi từ việc chỉ cập nhật hàm `add()` thành việc thay đổi cả signature và logic nội bộ của `todo.py`, bao gồm cả việc tái cấu trúc lớp Task/Việc bằng một class/dataclass.
*   **Hiểu · Technical Plan (Date Handling):** Đã tạo ra hàm tiện ích `_parse_and_normalize_date()` để xử lý chuyển đổi, validation và chuẩn hóa ngày tháng thành UTC day object, giải quyết vấn đề thiếu chi tiết về cách thức này.
*   **Hiểu · Detailed Implementation Plan:** Xác định rằng việc so sánh chỉ cần là Date-based (bỏ qua time component) sau khi đã chuẩn hóa bằng hàm tiện ích, vì nó đơn giản nhất và vẫn đảm bảo độ chính xác ngày tháng theo yêu cầu cốt lõi.
*   **Hiểu · Data Model:** Bổ sung một lớp/dataclass nội bộ `Task` để định nghĩa cấu trúc dữ liệu (id, title, done, due_date) thay vì thao tác trực tiếp trên dictionary, giúp tăng cường tính minh bạch và khả năng bảo trì code.
*   **Phản biện · Scope Control:** Đã cam kết rằng mọi module được thiết kế đều sẽ sử dụng các phương thức nội bộ của lớp `TodoList` để đảm bảo không có sự phụ thuộc vào state global hoặc dependency bên ngoài ngoại trừ thư viện `datetime`.
*   **Phản biện · Date Conversion:** Hàm tiện ích `_parse_and_normalize_date()` đã được thêm vào, bao gồm logic mô tả việc nhận chuỗi đầu vào và chuyển nó thành đối tượng UTC day.
*   **Phản biện · Overdue Comparison:** Loại bỏ sự phức tạp của việc so sánh full datetime object bằng cách chỉ sử dụng so sánh `datetime.date` (chỉ ngày) sau khi đã chuẩn hóa múi giờ, giảm rủi ro lỗi so sánh kiểu dữ liệu.
*   **Phản biện · Time Source:** Xác định rõ ràng rằng hàm `get_overdue_tasks()` phải nhận một tham số `today_utc: date` để đảm bảo tính kiểm thử và khả năng mô phỏng (mocking).
*   **NIT:** Đã thêm bước khởi tạo lớp Task/Việc bằng cách sử dụng dataclass nội bộ.
*   **NIT:** Giữ nguyên việc xác định rằng logic này phải là *date-based comparison* để đơn giản hóa, đồng thời vẫn giữ được tính chính xác về ngày theo yêu cầu cốt lõi.