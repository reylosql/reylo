select
  if({n:UInt64} = 0, 0, intDiv(toUInt64(100), {n:UInt64})) as scaled,
  if({n:UInt64} = 0, 0, 100 / {n:UInt64}) as share,
  if({n:UInt64} = 0, null, toNullable(toDecimal64(intDiv(3, {n:UInt64}), 2))) as price,
  if({n:UInt64} = 0, 0, toDecimal64(intDiv(3, {n:UInt64}), 2)) as total,
  if({n:UInt64} = 0, [], [toString(intDiv(4, {n:UInt64}))]) as tags,
  if({n:UInt64} = 0, 0, toInt128(intDiv(-10, toInt64({n:UInt64})))) as large,
  if({n:UInt64} = 0, [true], [toNullable(intDiv(100, {n:UInt64}) = 50)]) as flags,
  if({n:UInt64} = 0, toDate('2026-01-02'), toDate32(toDate32('2026-01-02') + intDiv(2, {n:UInt64}))) as day,
  multiIf({n:UInt64} = 0, toUInt8(1), intDiv(100, {n:UInt64}) > 0, toFloat64(intDiv(3, {n:UInt64})), 2.5) as weight
