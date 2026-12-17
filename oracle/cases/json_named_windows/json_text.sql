select json_build_object('rank', row_number() over w, 'price', s.price) as doc from sales s window w as (order by s.id)
