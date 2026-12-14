def mean(values):
    return sum(values) / len(values)


def median(values):
    values = sorted(values)
    return values[len(values) // 2]
