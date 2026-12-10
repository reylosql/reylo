select jsonb_build_object('v', coalesce(max(docs.a), jsonb_extract_path_text('{}', 'a'))) as j from docs join other on jsonb_extract_path_text('{}', 'a') is not null
