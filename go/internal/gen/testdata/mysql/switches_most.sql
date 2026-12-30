select max(cast(lit as unsigned)) as lit, bit_or(mask) as mask, max(cast(mask as unsigned)) as most from switches
