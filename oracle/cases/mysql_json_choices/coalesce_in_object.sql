select json_object('k', coalesce((select json_object('v', b.id) from entries b where b.id = e.id + 1), json_object('missing', e.id))) as doc from entries e
