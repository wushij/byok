ALTER TABLE cursor_run_traces ADD COLUMN input_tokens INTEGER;
ALTER TABLE cursor_run_traces ADD COLUMN output_tokens INTEGER;
ALTER TABLE cursor_run_traces ADD COLUMN total_tokens INTEGER;
ALTER TABLE cursor_run_traces ADD COLUMN cache_read_tokens INTEGER;
ALTER TABLE cursor_run_traces ADD COLUMN cache_write_tokens INTEGER;
ALTER TABLE cursor_run_traces ADD COLUMN reasoning_tokens INTEGER;
