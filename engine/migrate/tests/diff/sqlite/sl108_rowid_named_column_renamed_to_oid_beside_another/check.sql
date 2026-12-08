-- each row keeps its rowid (read here as rowid, since columns take oid and _rowid_): a mismatch overflows
select case when (select group_concat(r) from (select rowid as r from t order by 1)) = '7,12' then 1 else abs(-9223372036854775807 - 1) end;
