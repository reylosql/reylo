select array_to_json(array(select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a')) from other g join other h on jsonb_extract_path_text('{}', 'a') is not null having true)) as j from docs
