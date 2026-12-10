select jsonb_extract_path_text('{}', 'a') as v, count(*) in (select 1) as b from docs where jsonb_extract_path_text('{}', 'a') is not null
