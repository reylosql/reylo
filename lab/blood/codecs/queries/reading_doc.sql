select json_build_object('total', total) as doc from readings where id = :id
