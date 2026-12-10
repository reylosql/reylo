select jsonb_build_object('v', (select jsonb_extract_path_text('{}', 'a') || count(docs.id)::text)) as j from docs join other on jsonb_extract_path_text('{}', 'a') is not null
