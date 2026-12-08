-- each row keeps its rowid (read here as _rowid_, since a column takes rowid): a mismatch overflows
select case when (select group_concat(r) from (select _rowid_ as r from notes order by 1)) = '7,12' then 1 else abs(-9223372036854775807 - 1) end;
