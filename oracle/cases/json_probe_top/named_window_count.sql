select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a')) as j, rank() over w as r from docs where jsonb_extract_path_text('{}', 'a') is not null window w as (order by count(*))
