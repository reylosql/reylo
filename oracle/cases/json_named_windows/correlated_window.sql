select (select jsonb_build_object('rank', rank() over w, 'price', s.price) from sales s window w as (partition by s.region = r.region order by s.id) limit 1) as doc from regions r
