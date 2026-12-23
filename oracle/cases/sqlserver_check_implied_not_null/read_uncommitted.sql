set transaction isolation level read uncommitted;
select name from tokens where kind = 'service'
