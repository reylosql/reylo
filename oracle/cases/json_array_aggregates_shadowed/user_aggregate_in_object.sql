select jsonb_build_object('notes', json_agg_strict(i.note)) as doc from items i
