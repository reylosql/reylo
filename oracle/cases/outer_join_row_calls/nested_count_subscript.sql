select jsonb_extract_path_text('{}', 'a') as v from payments p
where jsonb_extract_path_text('{}', 'a') is not null order by (select (array[null::payments])[p.id].count)
