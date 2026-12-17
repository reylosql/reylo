select json_object('region', s.region, 'rank', rank() over w) as doc from sales s group by s.region with rollup window w as (order by s.region)
