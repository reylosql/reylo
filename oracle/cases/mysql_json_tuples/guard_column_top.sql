select coalesce(json_arrayagg(price), val) as doc, coalesce(json_array(quantity, price), tag) as pair from entries where id = 1 group by id
