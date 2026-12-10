insert into other (id, a) select -1000 - count(*)::int, jsonb_extract_path_text('{}', 'a') from docs where jsonb_extract_path_text('{}', 'a') is not null returning a
