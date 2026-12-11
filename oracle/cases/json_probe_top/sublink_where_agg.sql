select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a'), 'n', (select 1 where count(docs.id) >= 0)) as j from docs where jsonb_extract_path_text('{}', 'a') is not null
