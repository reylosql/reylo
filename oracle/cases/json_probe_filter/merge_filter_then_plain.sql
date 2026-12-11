select jsonb_build_object('xs', jsonb_agg(docs.a) filter (where jsonb_extract_path_text('{}', 'a') is not null), 'v', jsonb_extract_path_text('{}', 'a')) as j from docs
