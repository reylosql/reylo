select distinct on (count(*)) jsonb_extract_path_text('{}', 'a') as v from docs where jsonb_extract_path_text('{}', 'a') is not null
