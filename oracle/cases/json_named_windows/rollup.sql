select jsonb_build_object('region', s.region, 'rank', rank() over w) as doc from sales s group by rollup (s.region) window w as (order by sum(s.price))
