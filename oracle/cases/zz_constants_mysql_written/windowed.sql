select id, json_arrayagg(true) over () as a, json_arrayagg('x') over (order by id) as b, json_object('k', true, 'r', row_number() over (order by id)) as c from payment
