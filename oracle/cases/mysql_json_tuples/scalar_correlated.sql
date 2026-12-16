select e.id, (select json_array(f.tag, e.price) from entries f where f.id = e.id) as doc from entries e
