select json_agg_strict(i.note) as notes, jsonb_agg_strict(i.note) as more from items i
