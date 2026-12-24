select d, max(dt) as latest from dts where d >= :since and (dt < :before or ok = :ok) group by d
