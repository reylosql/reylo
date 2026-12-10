with s as (select jsonb_extract_path_text('{}', 'a') as v, json_arrayagg(a) as c from docs where jsonb_extract_path_text('{}', 'a') is not null) select v from s
