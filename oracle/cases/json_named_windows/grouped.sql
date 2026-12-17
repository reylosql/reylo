select jsonb_build_object('region', s.region, 'total', sum(s.price), 'rank', rank() over w) as doc from sales s group by s.region window w as (order by sum(s.price) desc)
