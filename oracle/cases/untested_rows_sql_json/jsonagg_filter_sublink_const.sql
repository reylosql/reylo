select jsonb_extract_path_text('{}', 'a') as v, (select json_arrayagg(1) filter (where d.a is null)) as m from docs d where jsonb_extract_path_text('{}', 'a') is not null
