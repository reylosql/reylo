select jsonb_extract_path_text('{}', 'a') as v, count(*) as c from docs where jsonb_extract_path_text('{}', 'a') is not null
