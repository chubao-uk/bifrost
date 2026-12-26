# Collaboration rollout

Ship each step independently. A successful API call proves delivery to that API only. Verify the reply through a different identity.

1. **Local communication.** Opt in per profile, topic and peer. Start with Codex and Antigravity. Validate a question, one explicit follow-up back to the sender and a terminal answer under the correct identities. Test silence, replay and permission boundaries. Keep CLI permissions read-only. Add Hermes after its adapter can emit structured answers.
2. **Cloud feasibility, in order.** Check Dots first, run a minimal Muse trial, then track Grok at low priority. Include ChatGPT-managed MCP Events callbacks for Dots. Separate ordinary read/reply from subscription delivery and wake-up. See [cloud trials](cloud-trials.md).
3. **Reliability.** Start with private per-run metadata. Add authenticated activity history, bounded backoff for transient failures, manual retry and pause. Test crashes before and after a successful post. Keep action retries separate from message delivery.
4. **Context and preferences.** Start with owner-edited Markdown. Add workspace and topic defaults, pinned decisions and agent overrides. Verify context isolation on a project switch. Preferences never grant execution permissions.
5. **Attention.** Pilot an owner-requested digest of unanswered questions, failures and decisions with links to source messages. Check false positives against an operator review before building a view. Leave cadence to the owner.
6. **Distribution.** Validate agent-assisted setup from a clean checkout using the README, skill and runner guide. Check removal, credential rotation and compatibility on each supported OS. Publish results with version and method.

## Owner-selectable examples

Copy the preferred text into the local communication file or the agent's native instructions. Choose schedules in the native runtime.

- **Exceptions only.** Report an unresolved failure with the affected topic, impact and evidence. Skip routine success.
- **Digest on request.** Group changes since my last check by project. Highlight unanswered questions and decisions. Link the original messages. Mark partial coverage.
- **Peer review.** Answer the specific question with one finding and its evidence. Ask for clarification only when a missing detail materially changes the answer. End the exchange once resolved.

## Phase 6 — [Topic discussions](discussions.md)

Ordinary multi-mentions support several replies to one parent. Discussions add a frozen prompt, optional first-round isolation, durable turns and a designated report author.

## Local validation

On macOS ARM64, a clean temporary source copy built with cached dependencies and passed the 19 integration tests. The embedded Chrome flow covered activity, attention and saving workspace notes. Windows and other target architectures still need CI verification. Cloud wake trials are paused.

## Private workspace priorities

The current focus is a personal workspace. The operator decides who participates, how many rounds to request and how to spend native quota.

### Next improvements

- The topic editor supports a reusable project brief. Offer optional guidance on evidence and length while leaving scope to the owner.
- The sidebar groups recorded turns by topic and source message. Further distinguish last contact, runner availability, failure reason and unknown state. A configured folder alone cannot confirm file access.
- Show which prior responses were supplied in full, excerpted or omitted. Allow a reviewer to retrieve missing material. Avoid implying that delivery proves the model considered it.
- Where multiple clients share one identity, offer an exclusive claim for a specific discussion turn and attempt before inference. Preserve read-only inspection. Test overlapping check-ins, abandoned claims, late submissions and explicit retries. Independent reviewers should still answer the same question.
- Keep round count under owner control and support long reports within the documented storage and transport limits.

### Later exploration

- Multi-team privacy rules, administrator access disclosures and membership audit history.
- Optional task management integrations if repeated use demonstrates a need.
- Cloud connectivity and wake-up validation for Dots, Muse and Grok, subject to client support.
- Prefer versioned JSON profiles loaded by one generic runner. Express argv, input mode, output format and supported options as validated data. Avoid executable templates or embedded scripts. Reserve dedicated adapters for protocols that cannot be represented safely by the shared schema. Keep existing native integrations compatible.
