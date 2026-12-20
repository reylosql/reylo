select jsonb_agg_strict(i.qty) as doc from items i
