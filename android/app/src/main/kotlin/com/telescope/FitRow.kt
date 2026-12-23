package com.telescope

import android.content.Context
import android.util.AttributeSet
import android.view.View
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.ceil
import kotlin.math.roundToInt

// Its children share one row evenly, unevenly where a word needs more than its share, and go one under the other once the row is too short for that
open class FitRow @JvmOverloads constructor(context: Context, attrs: AttributeSet? = null) : LinearLayout(context, attrs) {

    /** Between two children, whichever way they go. */
    protected open val gap = (8 * resources.displayMetrics.density).roundToInt()

    init {
        // Buttons with one line and two sit level instead of hanging from their text
        isBaselineAligned = false
    }

    /** The least width that keeps its children side by side. */
    fun sideBySide(): Int = (0 until childCount).map(::getChildAt).filter { it.visibility != GONE }.let { shown -> shown.sumOf(::needs) + gap * (shown.size - 1) }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val shown = (0 until childCount).map(::getChildAt).filter { it.visibility != GONE }
        val share = (MeasureSpec.getSize(widthMeasureSpec) - paddingLeft - paddingRight - gap * (shown.size - 1)) / shown.size.coerceAtLeast(1)
        val needs = shown.map(::needs)
        val even = needs.all { it <= share }
        val stacked = needs.sum() > share * shown.size
        orientation = if (stacked) VERTICAL else HORIZONTAL
        shown.forEachIndexed { i, child ->
            val lp = child.layoutParams as LayoutParams
            lp.width = if (stacked) ViewGroup.LayoutParams.MATCH_PARENT else if (even) 0 else needs[i]
            lp.height = if (stacked) ViewGroup.LayoutParams.WRAP_CONTENT else ViewGroup.LayoutParams.MATCH_PARENT
            lp.weight = if (stacked) 0f else 1f
            lp.marginStart = if (stacked || i == 0) 0 else gap
            lp.topMargin = if (stacked && i > 0) gap else 0
            lp.resolveLayoutDirection(layoutDirection)
        }
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
    }

    // A text that may take more lines only needs room for its longest word
    private fun needs(child: View): Int {
        val text = child as? TextView ?: return 0
        val whole = text.text.toString()
        val parts = if (text.maxLines == 1) listOf(whole) else whole.split(' ')
        return ceil(parts.maxOf { text.paint.measureText(it) }).toInt() + text.compoundPaddingLeft + text.compoundPaddingRight
    }
}
