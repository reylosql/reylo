select jsonb_agg_strict(distinct i.note) as notes, json_agg_strict(distinct i.qty) as quantities from items i
