declare @n nvarchar(100) = :name::nullable(nvarchar(100))
select id from customers where (@n is null or name = @n)
