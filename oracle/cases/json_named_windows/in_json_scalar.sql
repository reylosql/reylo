select jsonb_build_object('rank', json_scalar(rank() over w), 'price', s.price) as doc from sales s window w as (order by s.id)
