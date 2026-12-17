select json_object('rank', rank() over w, 'price', s.price) as doc from sales s window w as (order by s.id), v as (partition by s.region = ?)
