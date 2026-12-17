select s.region, jsonb_build_object('total', sum(s.price), 'rank', rank() over w) as doc from sales s group by 1 window w as (order by sum(s.price) desc, s.region)
