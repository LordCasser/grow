## ADDED Requirements

### Requirement: DraftQueue preserves multimodal image attachments across busy admission
When a user submits a prompt containing image attachments while a turn is active and the prompt enters `DraftQueue`, Grow SHALL preserve those attachments and reconstruct `ContentPart::Image` blocks when the draft drains on idle or is promoted via steer.

#### Scenario: Busy multimodal submission retains images on drain
- **WHEN** a user submits text plus an image while the root conversation is active
- **THEN** the enqueued `DraftQueueItem` retains the image attachment and delivers both text and image when drained or steered.
