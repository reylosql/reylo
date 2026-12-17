select json_object('prices', json_arrayagg(json_object('price', s.price)) over w, 'qty', s.qty) as doc from sales s window w as (partition by s.region)
