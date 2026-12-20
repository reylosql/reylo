select jsonb_object_agg(tag, jsonb_build_object('label', note, 'price', cost, 'paid', ok, 'n', qty)) as by_tag from items
