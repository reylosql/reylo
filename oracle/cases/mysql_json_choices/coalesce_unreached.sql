select coalesce((select json_object('v', b.id) from entries b where b.id = e.id + 1), json_object('id', e.id), json_object('never', e.tag)) as doc from entries e
