# Luồng spec: thiết kế trước, code sau

**Trạng thái:** cài đặt 2026-10-27 trên nhánh `feat/spec-flow`. Thiết kế (đã qua review 4 hướng):
[plans/261027-1505-code-spec-flow/design.md](../plans/261027-1505-code-spec-flow/design.md). Nguồn ý tưởng: Elephant-Goldfish
Model của Google ([nghiên cứu](../plans/reports/research-261027-1505-egm-elephant-goldfish.md)).

## Dùng thế nào

| Lệnh | Làm gì |
|---|---|
| `/brainstorm <ý tưởng>` | Mở một spec cho thư mục (`docs/designs/<YYMMDD>-<slug>.md`). Agent đọc code liên quan, hỏi **từng câu một**, xin bạn xác nhận ý tưởng trong 2-3 câu, rồi ghi brief. |
| `/draft [đường dẫn]` | Agent viết spec đầy đủ theo template, dừng hỏi bạn sau phần thiết kế rồi mới viết `## Detailed Implementation Plan`. |
| `/review [đường dẫn]` | Bốn reviewer **không thấy cuộc trò chuyện** đọc spec: **Cảnh** (toàn cảnh: gốc vấn đề, thừa, dùng lại), **Kiểm** (code được từ đây không, khớp code thật không — cộng một danh sách kiểm bằng máy), **Hiểu** (người mới đọc có hiểu), **Phản biện** (phương án khác, điểm hỏng, rủi ro). Còn Blocker: agent xử lý từng finding (FIX / CONTEST / ESCALATE / DECLINE) và ghi vào `## Review Log`. Không còn Blocker: agent chỉ báo cáo, không đụng vào spec; bạn `/approve` luôn, hoặc nói rõ phần cần sửa rồi `/review` lại. |
| `/approve` · `/approve force` | Duyệt bản spec hiện tại. Cần review của **đúng phiên bản này**, đủ 4 hướng, 0 Blocker; `force` bỏ qua phần review (vẫn cần đã có kế hoạch triển khai). |
| `/spec <yêu cầu>` | Viết spec, **không hỏi lại**: agent viết spec đầy đủ → daemon review → còn Blocker thì agent tự sửa → review lại (tối đa 3 lần) → **dừng trước khi duyệt**. Bạn `/approve`, hoặc gõ `/cook` để duyệt và viết code luôn. |
| `/spec` · `/spec use <path>` · `/spec done` · `/spec skip` | Trạng thái · mở spec có sẵn · đóng · bỏ qua cho một sửa nhỏ (chỉ khi `required`). Chữ khác sau `/spec` là một yêu cầu (dòng trên). |
| `/cook <ý tưởng>` · `/cook` | Chạy hết luồng, **không hỏi lại**: agent viết spec đầy đủ và tự chọn mọi điểm còn mở → daemon review → còn Blocker thì agent tự sửa → review lại (tối đa 3 lần) → daemon duyệt → agent viết code, tick task, chạy test. Gõ riêng `/cook` thì đưa spec đang mở đi tiếp từ chỗ nó đang đứng (bản đã review sạch, ví dụ sau `/spec`, được duyệt luôn, không review lại). |
| `/loop <yêu cầu>` | Agent làm yêu cầu qua từng lượt, **không hỏi lại**, tới khi câu trả lời kết thúc bằng dòng `LOOP: DONE`. Core **không giới hạn số vòng**; dừng bằng nút Stop. Không phụ thuộc luồng spec (chạy cả khi `off`). |

Một brief (chưa có kế hoạch triển khai) cũng `/review` được: bốn hướng chạy ở chế độ brainstorm (có cần làm không / migration /
dễ dùng không / chi phí và điểm hỏng).

### `/cook`

- **Gõ `/cook` chính là duyệt.** Lệnh chỉ chạy từ tin nhắn người gửi (cổng gateway "bật" chat đó); lịch hẹn, DAG, kanban gửi cùng
  chữ thì chỉ nhận một thông báo. Lần duyệt ghi `via: cook`.
- **Daemon nói nó đã làm gì**, bằng dòng 🍳 riêng giữa các lượt: kết quả mỗi lần review, lúc duyệt, lúc xong (số task đã tick).
- **Sau 3 lần review vẫn còn Blocker thì vẫn duyệt, ghi `forced`**, dòng 🍳 nói còn bao nhiêu Blocker, và lượt viết code được dặn tự xử
  lý chỗ spec sai hoặc thiếu. Spec viết 2 lần vẫn không có `## Detailed Implementation Plan` thì dừng.
- Lượt viết code không được sửa phần thiết kế của spec (sửa là khoá code lại); chỉ tick `- [x]`.
- Nút Stop dừng cả lượt chạy, kể cả lúc đang review giữa hai lượt (review đó không được ghi). Tin nhắn gửi trong lúc chạy chờ tới khi xong.

### `/spec <yêu cầu>`

- Như `/cook` tới bước duyệt, rồi dừng: dòng 📝 cho biết kết quả từng lần review và lúc xong ("đã qua review — /approve để duyệt,
  /cook để duyệt và viết code luôn", hoặc "còn N blocker sau 3 lần review"). Không lần duyệt nào được ghi, code không bị đụng.
- Chỉ chạy từ tin nhắn người gửi, như `/cook`. Thư mục đang có spec mở thì trả lời: `/spec` xem, `/cook` đi tiếp, `/spec done` đóng.

### `/loop <yêu cầu>`

- Mỗi vòng là một lượt bình thường của chat (giữ lịch sử). Vòng nào chưa xong thì kết thúc bằng phần còn lại và `LOOP: CONTINUE`;
  daemon gửi dòng 🔁 "vòng N" rồi chạy vòng tiếp. Câu trả lời có `LOOP: DONE` ở cuối (dấu cuối cùng thắng) thì dừng, kèm 🔁 số vòng.
- Không có giới hạn số vòng trong core. Hết vòng là do agent nói xong, bạn bấm Stop, hoặc một lượt lỗi. Các vòng chạy nối tiếp nhau
  trong một vòng lặp của pool (không lồng nhau): 300 vòng liền không làm tràn stack.
- Thư mục có spec đang mở mà chưa duyệt (và luồng spec không `off`) thì bị từ chối ngay, vì không vòng nào sửa được file ở đó.
- Chỉ chạy từ tin nhắn người gửi; lịch hẹn, DAG gửi cùng chữ chỉ nhận thông báo.

## Điều gì được bảo đảm

- **Thiết kế trước khi code.** Thư mục có spec đang mở mà chưa duyệt → mọi `Edit`/`Write`/`NotebookEdit` vào file ngoài
  `docs/designs/*.md` và mọi `Bash` không chỉ-đọc trong thư mục đó bị từ chối, kể cả khi `codeAutonomy = full`. Lời từ chối nói
  lệnh nào mở khoá.
- **Mọi chat xem spec trước khi làm tiếp.** Mỗi lượt của mọi chat làm việc trong thư mục đó có khối `<spec>` (đường dẫn, giai
  đoạn, mục tiêu, việc còn lại, luật). Sau khi duyệt, lần sửa đầu tiên của một chat chưa đọc bản spec hiện tại bị từ chối **kèm toàn
  văn spec trong lời từ chối**; sửa lại lần nữa thì được (model nhỏ không tự `Read` khi được bảo). Spec dài hơn 24.000 ký tự thì phải
  `Read` trọn file. Xoá lịch sử chat (`reset`, "clear context", compaction) thì phải xem lại.
- **Câu trả lời không nói sai việc đã làm.** Khi cổng đã chặn mà file chưa đổi, câu trả lời có dòng "⚠️ Luồng spec đã chặn…". Sau
  `/review`, nếu agent không sửa spec mà vẫn còn Blocker thì bị nhắc một lần, và câu trả lời có dòng 📋 cho biết thiết kế đổi hay không.
- **Review không có Blocker không tự mất hiệu lực.** Trong lượt báo cáo kết quả của một review đầy đủ, 0 Blocker, spec đang mở bị khoá
  với agent (`Error: [spec] This design passed its review…`), vì một lần sửa thiết kế sẽ làm review thành bản cũ và `/approve` từ chối.
  Major để bạn quyết; bạn bảo sửa thì agent sửa được (kể cả nhắn ngay trong lượt đó), khi đó phải `/review` lại.
- **Chỉ người duyệt.** `/approve` chỉ được nhận từ tin nhắn người gửi (web/desktop, kênh, REST chat của phiên Code); lịch hẹn,
  DAG, kanban không duyệt được; tool của agent không ghi được kho duyệt.
- **Sửa thiết kế sau khi duyệt thì khoá lại.** Tick `- [x]`, đổi `**Status:**`/`**Date:**`, ghi thêm vào `## Review Log` cuối
  file, đổi CRLF/NFC không tính là sửa.

## Setting

Settings → Agent behavior → **Spec flow** (`specFlow` trong `config.json`, `/api/agent-behavior`):

| Giá trị | Nghĩa |
|---|---|
| `on` (mặc định) | Không giữ gì cho tới khi bạn mở spec (`/brainstorm`, `/spec <yêu cầu>`, `/cook`); khi đó chỉ thư mục có spec đang mở bị giữ. |
| `required` | Phiên Code và chat dự án phải có spec được duyệt trước lần sửa đầu tiên; `/spec skip` cho sửa nhỏ. Chat thường trong git repo theo `on`. |
| `off` | Tắt khối `<spec>`, cổng và lệnh (trừ `/loop`). File trong repo không bị đụng. |

## Lưu ở đâu

- Spec: `<thư mục>/docs/designs/*.md` — agent ghi, bạn đọc và commit cùng code.
- Trạng thái (spec nào đang mở, review cuối, duyệt và hash): `~/.senclaw/specs/<16 hex của đường dẫn>/state.json`; báo cáo
  review đầy đủ (kèm nguyên văn từng hướng): `…/reviews/<slug>-<thời gian>.md`. Chỉ daemon ghi.

## Giới hạn đã chấp nhận

- `Bash` ghi đè `state.json` khi `codeAutonomy = full` (ở `ask`/`auto` thì hỏi).
- Không chặn: tool MCP ghi file (`doc_write`, wiki), lịch `script`, subagent trong git worktree riêng (sửa nằm trên nhánh, người merge).
- Review trên model local chậm: 4 lệnh gọi tuần tự, tối đa 600 s mỗi hướng; nút Stop không huỷ một review đang chạy.
- `Bash` được xét theo thư mục nó chạy: chat có thư mục là thư mục **cha** của một thư mục có spec có thể `cd` vào đó.
- Provider đi qua `dispatch_completion` (vd. Antigravity) không báo lý do dừng, nên một câu trả lời bị cắt ở giới hạn token không bị nhận ra.
- Cổng chỉ ép "đã duyệt" và "đã đọc"; "làm đúng spec" là lời dặn trong khối `<spec>`.
