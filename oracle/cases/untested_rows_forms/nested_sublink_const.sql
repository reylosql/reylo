select jsonb_extract_path_text('{}', 'a') as v, (select max((select d.a))) as m from docs d where jsonb_extract_path_text('{}', 'a') is not null
