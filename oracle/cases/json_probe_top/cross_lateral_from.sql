select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a')) as j, count(*) as c from docs cross join lateral (select 1 as one where jsonb_extract_path_text('{}', 'a') is not null) z
