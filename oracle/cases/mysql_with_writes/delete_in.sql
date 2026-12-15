with x as (select 1 as a) delete from t where a in (select a from x)
