select coalesce((select json_object('v', b.id) from entries b where b.id = e.id + 1), null, json_object('missing', e.id)) as doc from entries e
