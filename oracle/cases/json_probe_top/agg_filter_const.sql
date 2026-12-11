select jsonb_build_object('xs', jsonb_agg(jsonb_extract_path_text('{}', 'a')) filter (where jsonb_extract_path_text('{}', 'a') is not null)) as j from docs
