select jsonb_build_object('rank', rank() over v, 'price', s.price) as doc from sales s window w as (partition by s.region), v as (w order by s.price)
