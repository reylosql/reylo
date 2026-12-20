select jsonb_build_object('id', o.id, 'tags', json_array(select h.tag from holdings h where h.owner_id = o.id)) as doc from owners o
