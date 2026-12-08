from array_types import DenseVector


def scale_vector(factor: int) -> DenseVector:
    return DenseVector([factor, factor * 2, factor * 3])
