"""Crea i file GRIB di prova per core/src/grib.rs (serve ecCodes: pip install eccodes eccodeslib).

U a 10 m = lat + lon/100 + ora (m/s), V = -U; griglia 2°..5° N × 8°..12° E, passo 0,5°; ore 0, 3, 6.
"""
import sys
import eccodes as ec

OUT = sys.argv[1] if len(sys.argv) > 1 else '.'


def grid(h, j_pos):
    for k, v in [('Ni', 9), ('Nj', 7), ('iDirectionIncrementInDegrees', 0.5), ('jDirectionIncrementInDegrees', 0.5),
                 ('longitudeOfFirstGridPointInDegrees', 8.0), ('longitudeOfLastGridPointInDegrees', 12.0),
                 ('jScansPositively', j_pos)]:
        ec.codes_set(h, k, v)
    a, b = (2.0, 5.0) if j_pos else (5.0, 2.0)
    ec.codes_set(h, 'latitudeOfFirstGridPointInDegrees', a)
    ec.codes_set(h, 'latitudeOfLastGridPointInDegrees', b)


def write(name, edition, packing=None, j_pos=0, hole=False):
    with open(f'{OUT}/{name}', 'wb') as f:
        for step in (0, 3, 6):
            for comp in ('u', 'v'):
                h = ec.codes_grib_new_from_samples('regular_ll_sfc_grib1' if edition == 1 else 'regular_ll_sfc_grib2')
                grid(h, j_pos)
                ec.codes_set(h, 'dataDate', 20261205)
                ec.codes_set(h, 'dataTime', 0)
                if edition == 1:
                    ec.codes_set(h, 'centre', 7)
                    ec.codes_set(h, 'table2Version', 2)
                    ec.codes_set(h, 'indicatorOfParameter', 33 if comp == 'u' else 34)
                    ec.codes_set(h, 'indicatorOfTypeOfLevel', 105)
                    ec.codes_set(h, 'level', 10)
                    ec.codes_set(h, 'P1', step)
                else:
                    ec.codes_set(h, 'centre', 7)
                    ec.codes_set(h, 'discipline', 0)
                    ec.codes_set(h, 'parameterCategory', 2)
                    ec.codes_set(h, 'parameterNumber', 2 if comp == 'u' else 3)
                    ec.codes_set(h, 'typeOfFirstFixedSurface', 103)
                    ec.codes_set(h, 'scaleFactorOfFirstFixedSurface', 0)
                    ec.codes_set(h, 'scaledValueOfFirstFixedSurface', 10)
                    ec.codes_set(h, 'indicatorOfUnitOfTimeRange', 1)
                    ec.codes_set(h, 'forecastTime', step)
                ec.codes_set(h, 'bitsPerValue', 16)
                rows = [2.0 + 0.5 * j for j in range(7)]
                if not j_pos:
                    rows.reverse()
                lats = [la for la in rows for _ in range(9)]
                lons = [8.0 + 0.5 * i for _ in rows for i in range(9)]
                vals = [(la + lo / 100.0 + step) * (1 if comp == 'u' else -1) for la, lo in zip(lats, lons)]
                ec.codes_set_values(h, vals)
                if packing:
                    ec.codes_set(h, 'packingType', packing)
                if hole:
                    ec.codes_set(h, 'missingValue', 9999)
                    ec.codes_set(h, 'bitmapPresent', 1)
                    vals[0] = 9999
                ec.codes_set_values(h, vals)
                f.write(ec.codes_get_message(h))
                ec.codes_release(h)


write('vento-grib1.grb', 1)
write('vento-grib2-semplice.grb2', 2, 'grid_simple')
write('vento-grib2-complesso.grb2', 2, 'grid_complex_spatial_differencing')
write('vento-grib2-maschera.grb2', 2, 'grid_complex', j_pos=1, hole=True)
