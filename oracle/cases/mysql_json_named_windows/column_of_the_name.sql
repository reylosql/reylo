select json_object('qty', qty, 'price', price) as doc from sales window qty as (order by id)
