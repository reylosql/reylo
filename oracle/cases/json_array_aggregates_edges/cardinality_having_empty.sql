select json_arrayagg(e.qty) as qs, jsonb_agg_strict(e.note) as notes from empty_items e having count(*) > 0
