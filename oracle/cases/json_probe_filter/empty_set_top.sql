select jsonb_build_object('xs', jsonb_agg(jsonb_extract_path_text('{}', 'a')) filter (where true)) as j from docs where jsonb_extract_path_text('{}', 'a') is not null group by ()
