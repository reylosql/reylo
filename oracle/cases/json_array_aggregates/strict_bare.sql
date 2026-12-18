select json_agg_strict(i.note) as notes, jsonb_agg_strict(i.cost) as costs from items i
