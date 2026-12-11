select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a'), 'n', count(*)) as j from docs join other on jsonb_extract_path_text('{}', 'a') is not null group by ()
