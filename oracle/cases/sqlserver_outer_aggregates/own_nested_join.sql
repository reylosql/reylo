select (select max(x.id) as m from (orders x join payments y on y.id = x.id) for json path, without_array_wrapper) as doc from customers c
