select json_object('rank', rank() over w, 'manager', r.manager, 'price', s.price) as doc from sales s left join regions r on r.region = s.region window w as (partition by r.manager order by s.id)
