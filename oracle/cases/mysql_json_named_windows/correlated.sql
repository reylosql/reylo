select r.region, (select json_object('rank', rank() over w, 'manager', r.manager) from sales s window w as (order by s.region = r.region) limit 1) as doc from regions r
