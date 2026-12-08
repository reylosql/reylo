-- each row keeps its rowid (read here as rowid): a mismatch overflows
select case when (select group_concat(r) from (select rowid as r from events order by 1)) = '5,9' then 1 else abs(-9223372036854775807 - 1) end;
