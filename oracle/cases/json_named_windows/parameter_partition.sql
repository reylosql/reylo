select jsonb_build_object('rank', rank() over w, 'price', s.price) as doc from sales s window w as (partition by s.region = $1::text order by s.id)
