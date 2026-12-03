-- Reuse the synthetic Composer provider, with the exact native Deep cohort.
BEGIN;
UPDATE agents SET user_id=(SELECT id FROM users WHERE email='native-chat-browser@example.com')
WHERE code='native-chat-browser-observer';
UPDATE llm_profiles SET text_standard_llm_id=text_low_llm_id
WHERE code='synthetic-browser-composer';
UPDATE messenger_rooms SET topic_id=NULL,label='Synthetic Deep room'
WHERE external_id='native-browser-composer-fixture';
COMMIT;
