with x as (select 1 as a) delete t from t join x on t.a = x.a
