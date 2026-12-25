select tested.v as tested, untested.v as untested from (select `a``b` as v from quoted where `a``b` is not null) as tested, (select `a``b` as v from quoted where `a````b` is not null) as untested
