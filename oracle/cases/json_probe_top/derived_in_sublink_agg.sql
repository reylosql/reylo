select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a'), 'n', (select z.c from (select count(docs.id) as c) z)) as j from docs where jsonb_extract_path_text('{}', 'a') is not null
