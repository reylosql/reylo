select json_array(e.id, f.tag, f.price, f.id is null) as doc from entries e left join entries f on e.id = f.id - 1
