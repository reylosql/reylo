select cast(round(cast(146.34 as decimal(18, 2)) * :rate, 2) as decimal(18, 2)) as total,
  cast(round(cast(146.34 as decimal(18, 2)) * isnull(:adjusted, 1.0), 2) as decimal(18, 2)) as adjusted,
  cast(round(cast(2124.64 as money) * :fee, 2) as decimal(18, 2)) as fee
