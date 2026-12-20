select jsonb_build_object('rank', rank() over (w order by s.price), 'price', s.price) as doc from sales s window w as (partition by s.region)
