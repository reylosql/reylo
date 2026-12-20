select r.region, (select json_object('rank', rank() over w, 'price', s.price) from sales s where s.region = r.region window w as (order by s.id) limit 1) as doc from regions r
