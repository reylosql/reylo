select (select max(c.profile.value('(/p/@tier)[1]', 'int')) as tier from orders o for json path, without_array_wrapper) as doc from customers c
