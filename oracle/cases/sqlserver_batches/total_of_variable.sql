-- A total returns its row over none, where a variable the WHERE compares is NULL.
declare @since int = null
select @since as since, count(*) as n, json_object('since': @since, 'n': count(*)) as doc from orders where id > @since
