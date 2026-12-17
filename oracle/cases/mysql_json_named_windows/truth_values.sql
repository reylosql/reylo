select json_object('cheap', s.price < 5, 'any', max(s.price < 5) over w, 'first', row_number() over w = 1) as doc from sales s window w as (order by s.id)
