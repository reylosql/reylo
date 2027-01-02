select
  if({n:UInt64} = 0, 0, {n:UInt64} * 1000) as scaled,
  if({n:UInt64} = 0, 0, 100 / {n:UInt64}) as share,
  if({n:UInt64} = 0, null, toDecimal64(1.5, 2)) as price,
  if({n:UInt64} = 0, 0, toDecimal64(1.5, 2)) as total,
  if({n:UInt64} = 0, [], ['a', 'b']) as tags,
  if({n:UInt64} = 0, 0, toInt128(-5)) as large
