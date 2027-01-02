select d.top as c from (select * from (select distinct max(greatest(:a, :b)) as top from t0) as i where :k is null) as d
