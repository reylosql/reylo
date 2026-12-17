select s.region, json_object('rank', rank() over w, 'sales', count(*)) as doc from sales s group by s.region window w as (order by s.region), v as (order by count(*))
