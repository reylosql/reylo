declare @sum decimal(12, 2) = 0
select @sum += total from orders
select @sum as total
