select ifnull((select json_object('v', b.id) from entries b where b.id = e.id + 1), json_array(e.id, e.tag)) as doc from entries e
