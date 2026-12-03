## ADDED Requirements

### Requirement: DraftQueue reorder is atomic and failed admissions preserve queued items
`DraftQueue` mutations MUST be atomic on invalid input, failed steer or idle submissions MUST restore popped drafts to the front of the queue, and prompts released from edit-hold or enqueued across an active-to-idle transition MUST drain immediately once the root conversation is idle.

#### Scenario: Invalid reorder leaves queue order and contents untouched
- **WHEN** `DraftQueue::reorder` receives duplicate IDs or an unknown item ID
- **THEN** it returns an error and preserves all existing queue items in their original order

#### Scenario: Releasing an edit hold while idle drains the prompt immediately
- **WHEN** the last held draft item in `DraftQueue` has its edit hold released or saved while the root conversation is already `idle`
- **THEN** the runtime immediately drains and submits the ready draft instead of stranding it in the queue

#### Scenario: Failed idle submission restores the draft to the front of the queue
- **WHEN** submitting a popped `DraftQueueItem` fails at an idle boundary or interjection
- **THEN** the item is re-inserted at the front of `DraftQueue` and `RuntimeEvent::QueueUpdated` is emitted so the user's text is not lost
