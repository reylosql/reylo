select (select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a'))) as j, count(*) as c from docs join other on jsonb_extract_path_text('{}', 'a') is not null
