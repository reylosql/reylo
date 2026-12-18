select json_arrayagg(e.cost) as costs, jsonb_agg_strict(e.note) as notes from empty_items e
