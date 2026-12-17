select json_arrayagg(s.price) over w as prices, json_object('price': s.price) as doc from sales s window w as (order by s.id)
