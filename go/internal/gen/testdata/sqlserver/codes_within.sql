select code from codes where at >= :from and at < dateadd(hour, 1, :from) order by code
