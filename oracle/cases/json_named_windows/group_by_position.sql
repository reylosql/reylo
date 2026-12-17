select s.price, jsonb_build_object('rank', rank() over w, 'price', s.price) as doc from sales s group by 1 window w as (order by count(*) desc)
