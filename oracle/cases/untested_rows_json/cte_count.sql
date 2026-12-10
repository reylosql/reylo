with s as (select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a')) as j, count(*) as c from docs where jsonb_extract_path_text('{}', 'a') is not null) select j from s
