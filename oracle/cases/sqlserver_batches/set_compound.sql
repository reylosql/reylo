declare @n int = 1
set @n += :by
select @n -= 2
select @n as n
