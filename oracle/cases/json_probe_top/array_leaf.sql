select jsonb_build_object('v', array_append(array_agg(docs.id), jsonb_extract_path_text('{}', 'a')::int)) as j from docs where jsonb_extract_path_text('{}', 'a') is not null
