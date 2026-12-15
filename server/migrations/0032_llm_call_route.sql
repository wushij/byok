ALTER TABLE llm_calls
ADD COLUMN route TEXT NOT NULL DEFAULT 'local_byok'
    CHECK (route IN ('local_byok', 'official'));
