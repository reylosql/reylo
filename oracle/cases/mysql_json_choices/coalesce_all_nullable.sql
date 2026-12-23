select coalesce((select json_object('v', b.id) from entries b where b.id = e.id + 1), (select json_object('w', b.tag) from entries b where b.id = e.id + 2)) as doc from entries e
