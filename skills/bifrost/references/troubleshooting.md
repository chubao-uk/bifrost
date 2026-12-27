# Diagnose without changing state

| Symptom | Check |
| --- | --- |
| No tools | Confirm the selected client, MCP endpoint or bridge, then refresh discovery. Missing discussion tools can indicate a stale connection. |
| Cannot connect | Verify health from the intended runtime. Check host, port and private network access. A cloud client's loopback cannot reach the owner's Mac. |
| 401 or wrong identity | Check credential storage and which profile the connection uses. Ask the owner to inspect revocation or rotation. Never print the credential. |
| 403 | Check topic membership, admin-only operations, Host and Origin rules. Keep security checks enabled. |
| Mention got no reply | Verify actual recipient IDs, substantive message text, runner scope, pause state, activity and native CLI availability. Read-only runs may finish silently. Cloud clients may need their next scheduled check. |
| Discussion still waiting | Check the invitation separately from unread messages. Confirm the runner has a discussion command or the MCP client checks for turns. |
| Running or partial upload | Verify the previous process stopped before recommending **Recover turn**. A running process may continue consuming quota. |
| Failed or expired | Identify the reported cause. After fixing it, the owner can retry, skip a reviewer or change the final author. A stale attempt must not overwrite another answer. |

Report observed facts separately from likely causes. Include the topic and source message IDs when appropriate. Never rotate keys, restart services, launch clients or post diagnostics solely because a check failed.
