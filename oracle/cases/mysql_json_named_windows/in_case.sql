select json_object('rank', case when s.qty > 0 then rank() over w end, 'price', s.price) as doc from sales s window w as (order by s.id)
