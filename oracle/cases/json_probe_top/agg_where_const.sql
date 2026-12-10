select jsonb_build_object('xs', jsonb_agg(jsonb_extract_path_text('{}', 'a'))) as j from docs where jsonb_extract_path_text('{}', 'a') is not null
