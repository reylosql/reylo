select a from k where a in ((select k2.a from k k2 where k2.b = :b))
