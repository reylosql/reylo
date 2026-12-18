select json_arrayagg(case when i.qty is null then 'null'::jsonb else to_jsonb(i.qty) end) as quantities from items i
